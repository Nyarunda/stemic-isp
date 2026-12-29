import { createRouter, createWebHistory } from 'vue-router'
import { can, loadSession, nextStep, session } from './session'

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
        { path: 'customers', component: () => import('./views/CustomersView.vue') },
        { path: 'customers/import', component: () => import('./views/CustomersImportView.vue'), meta: { permission: 'customers.read' } },
        { path: 'customers/:id/billing', component: () => import('./views/CustomerBillingView.vue') },
        { path: 'reports/billing', component: () => import('./views/BillingReportView.vue') },
        { path: 'billing/settings', component: () => import('./views/BillingSettingsView.vue') },
        { path: 'support-settings', component: () => import('./views/SupportSettingsView.vue'), meta: { permission: 'tickets.read' } },
        { path: 'portal-settings', component: () => import('./views/PortalSettingsView.vue') },
        { path: 'readiness', component: () => import('./views/ReadinessView.vue'), meta: { permission: 'tenant.manage' } },
        { path: 'plans', component: () => import('./views/PlansView.vue') },
        { path: 'mpesa', component: () => import('./views/MpesaReceiptsView.vue') },
        { path: 'sms', component: () => import('./views/SmsSettingsView.vue') },
        { path: 'sms/campaigns', component: () => import('./views/SmsCampaignsView.vue'), meta: { permission: 'customers.read' } },
        { path: 'agents', component: () => import('./views/AgentsView.vue') },
        { path: 'online', component: () => import('./views/OnlineView.vue') },
        { path: 'network/incidents', component: () => import('./views/NetworkIncidentsView.vue') },
        { path: 'routers', component: () => import('./views/RoutersView.vue') },
        { path: 'users', component: () => import('./views/UsersView.vue') },
        { path: 'journal', component: () => import('./views/JournalView.vue') },
        { path: 'audit', component: () => import('./views/AuditView.vue') },
        { path: 'secrets', component: () => import('./views/SecretsView.vue') },
        { path: 'profile', component: () => import('./views/ProfileView.vue') },
        { path: 'platform/overview', component: () => import('./views/PlatformOverviewView.vue') },
        { path: 'platform/health', component: () => import('./views/PlatformHealthView.vue') },
        { path: 'platform/tenants', component: () => import('./views/PlatformTenantsView.vue') },
        { path: 'platform/tenants/:id', component: () => import('./views/PlatformTenantView.vue') },
        { path: 'platform/staff', component: () => import('./views/PlatformStaffView.vue') },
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
  return true
})

export default router
