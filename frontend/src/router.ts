import { createRouter, createWebHistory } from 'vue-router'
import { loadSession, nextStep, session } from './session'

const router = createRouter({
  history: createWebHistory(),
  routes: [
    { path: '/invite', component: () => import('./views/InviteView.vue'), meta: { public: true } },
    { path: '/login', component: () => import('./views/LoginView.vue'), meta: { public: true } },
    { path: '/mfa', component: () => import('./views/MfaView.vue'), meta: { bare: true } },
    { path: '/select-isp', component: () => import('./views/SelectIspView.vue'), meta: { bare: true } },
    {
      path: '/',
      component: () => import('./layouts/AppShell.vue'),
      children: [
        { path: '', component: () => import('./views/DashboardView.vue') },
        { path: 'users', component: () => import('./views/UsersView.vue') },
        { path: 'journal', component: () => import('./views/JournalView.vue') },
        { path: 'audit', component: () => import('./views/AuditView.vue') },
        { path: 'secrets', component: () => import('./views/SecretsView.vue') },
        { path: 'platform/tenants', component: () => import('./views/PlatformTenantsView.vue') },
      ],
    },
  ],
})

router.beforeEach(async (to) => {
  if (!session.loaded) await loadSession()
  const me = session.me
  if (to.path === '/invite') return true
  if (to.meta.public) return me ? (nextStep(me) ?? '/') : true
  if (!me) return { path: '/login', query: { next: to.fullPath } }
  const step = nextStep(me)
  if (step && to.path !== step && !(step === '/select-isp' && to.path === '/mfa')) return step
  return true
})

export default router
